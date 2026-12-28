// The shortcut that opens the chat from any app. A hot key needs no permission and sees no other keys.

import AppKit
import Carbon.HIToolbox

struct Shortcut: Equatable {
    /// Bits of Carbon: controlKey, optionKey, shiftKey, cmdKey.
    let modifiers: Int
    let key: String

    private static let named: [String: Int] = [
        "space": kVK_Space, "enter": kVK_Return, "return": kVK_Return, "tab": kVK_Tab, "escape": kVK_Escape, "esc": kVK_Escape,
        "backspace": kVK_Delete, "delete": kVK_ForwardDelete, "home": kVK_Home, "end": kVK_End, "pageup": kVK_PageUp,
        "pagedown": kVK_PageDown, "left": kVK_LeftArrow, "right": kVK_RightArrow, "up": kVK_UpArrow, "down": kVK_DownArrow,
        "f1": kVK_F1, "f2": kVK_F2, "f3": kVK_F3, "f4": kVK_F4, "f5": kVK_F5, "f6": kVK_F6, "f7": kVK_F7, "f8": kVK_F8,
        "f9": kVK_F9, "f10": kVK_F10, "f11": kVK_F11, "f12": kVK_F12,
    ]
    /// Where the keys are on a US keyboard, for a layout that can't be read.
    private static let letters: [String: Int] = [
        "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15,
        "y": 16, "t": 17, "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28, "0": 29,
        "]": 30, "o": 31, "u": 32, "[": 33, "i": 34, "p": 35, "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43,
        "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
    ]

    /// Reads "ctrl+alt+s". Nil without a modifier or without exactly one key.
    init?(_ text: String) {
        var modifiers = 0
        var key: String?
        for part in text.lowercased().split(separator: "+", omittingEmptySubsequences: false).map({ $0.trimmingCharacters(in: .whitespaces) }) {
            switch part {
            case "ctrl", "control": modifiers |= controlKey
            case "alt", "opt", "option": modifiers |= optionKey
            case "shift": modifiers |= shiftKey
            case "cmd", "command", "meta", "super": modifiers |= cmdKey
            default:
                guard key == nil, Self.named[part] != nil || Self.letters[part] != nil else { return nil }
                key = part
            }
        }
        guard let key, modifiers != 0 else { return nil }
        self.modifiers = modifiers
        self.key = key
    }

    /// As menus write it: ⌃⌥S.
    var shown: String {
        let signs = [(controlKey, "⌃"), (optionKey, "⌥"), (shiftKey, "⇧"), (cmdKey, "⌘")]
        return signs.filter { modifiers & $0.0 != 0 }.map(\.1).joined() + (key.count == 1 ? key.uppercased() : key.capitalized)
    }

    /// The key that types this letter on the keyboard in use, which on a French one is elsewhere.
    var code: Int {
        if let code = Self.named[key] { return code }
        let usual = Self.letters[key] ?? 0
        guard let source = TISCopyCurrentASCIICapableKeyboardLayoutInputSource()?.takeRetainedValue(),
              let property = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) else { return usual }
        let data = Unmanaged<CFData>.fromOpaque(property).takeUnretainedValue() as Data
        return data.withUnsafeBytes { raw in
            guard let layout = raw.bindMemory(to: UCKeyboardLayout.self).baseAddress else { return usual }
            func types(_ code: Int) -> Bool {
                var dead: UInt32 = 0
                var length = 0
                var typed = [UniChar](repeating: 0, count: 4)
                let status = UCKeyTranslate(layout, UInt16(code), UInt16(kUCKeyActionDisplay), 0, UInt32(LMGetKbdType()),
                                            OptionBits(kUCKeyTranslateNoDeadKeysMask), &dead, typed.count, &length, &typed)
                return status == noErr && String(utf16CodeUnits: typed, count: length) == key
            }
            return types(usual) ? usual : (0..<51).first(where: types) ?? usual
        }
    }
}

@MainActor final class Hotkey: NSObject {
    static let signature: OSType = 0x4E42_5354 // NBST

    private let pressed: () -> Void
    /// Its letter is on another key now, so it has to be set again.
    private let moved: (Shortcut) -> Void
    private let place: (Shortcut) -> Int
    private var shortcut: Shortcut?
    private(set) var code: Int?
    private var registered: EventHotKeyRef?
    private var handler: EventHandlerRef?

    init(pressed: @escaping () -> Void, moved: @escaping (Shortcut) -> Void, place: @escaping (Shortcut) -> Int = \.code) {
        self.pressed = pressed
        self.moved = moved
        self.place = place
        super.init()
        // Otherwise it comes only while this app is the active one, which it never is.
        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(layoutChanged), name: NSNotification.Name(kTISNotifySelectedKeyboardInputSourceChanged as String),
            object: nil, suspensionBehavior: .deliverImmediately)
    }

    @objc func layoutChanged() {
        guard let shortcut, place(shortcut) != code else { return }
        moved(shortcut)
    }

    /// False when macOS doesn't give us this one. The one before is gone either way.
    func set(_ shortcut: Shortcut) -> Bool {
        listen()
        if let registered { UnregisterEventHotKey(registered) }
        registered = nil
        let code = place(shortcut)
        (self.shortcut, self.code) = (shortcut, code)
        let id = EventHotKeyID(signature: Self.signature, id: 1)
        return RegisterEventHotKey(UInt32(code), UInt32(shortcut.modifiers), id, GetApplicationEventTarget(), 0, &registered) == noErr
    }

    private func listen() {
        guard handler == nil else { return }
        var kind = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, event, me in
            var id = EventHotKeyID()
            GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
                              MemoryLayout<EventHotKeyID>.size, nil, &id)
            // Drawing has a hot key of its own for Escape.
            guard id.signature == Hotkey.signature, let me else { return OSStatus(eventNotHandledErr) }
            let hotkey = Unmanaged<Hotkey>.fromOpaque(me).takeUnretainedValue()
            MainActor.assumeIsolated { hotkey.pressed() }
            return noErr
        }, 1, &kind, Unmanaged.passUnretained(self).toOpaque(), &handler)
    }
}
