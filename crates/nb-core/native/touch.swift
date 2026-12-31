// Secrets that only the owner's fingerprint opens. The key is made in the Mac's Secure Enclave and never
// leaves it, so nobody can open them without the owner's yes on this Mac, whatever they read from the disk.

import AppKit
import CryptoKit
import Foundation
import LocalAuthentication

public typealias Bytes = UnsafeMutablePointer<UInt8>
public typealias Out = UnsafeMutablePointer<Bytes?>
public typealias Size = UnsafeMutablePointer<Int>

private let done: Int32 = 0
private let refused: Int32 = 1
private let failed: Int32 = 2

private func give(_ data: Data, _ out: Out, _ size: Size) {
    let copy = Bytes.allocate(capacity: max(data.count, 1))
    data.copyBytes(to: copy, count: data.count)
    out.pointee = copy
    size.pointee = data.count
}

/// How the answer to a caller ends for this error: a no of the person, or what went wrong.
func outcome(_ error: Error) -> (status: Int32, why: String) {
    var cause = error as NSError
    while let inner = cause.userInfo[NSUnderlyingErrorKey] as? NSError { cause = inner }
    if cause.domain == LAErrorDomain,
       [LAError.userCancel, .appCancel, .systemCancel, .userFallback, .authenticationFailed].contains(where: { $0.rawValue == cause.code }) {
        return (refused, "")
    }
    return (failed, cause.localizedDescription)
}

private func fail(_ error: Error, _ out: Out, _ size: Size) -> Int32 {
    let (status, why) = outcome(error)
    if status == failed { give(Data(why.utf8), out, size) }
    return status
}

struct Problem: LocalizedError {
    let errorDescription: String?
    init(_ why: String) { errorDescription = why }
}

private func data(_ start: UnsafePointer<UInt8>, _ count: Int) -> Data { Data(bytes: start, count: count) }

private func symmetricKey(_ shared: SharedSecret, _ sender: Data) -> SymmetricKey {
    shared.hkdfDerivedSymmetricKey(using: SHA256.self, salt: sender, sharedInfo: Data("nb-code sign-in".utf8), outputByteCount: 32)
}

/// The prompts on screen, by the number their caller gave them, so that they can be taken back.
final class Prompts: @unchecked Sendable {
    private let lock = NSLock()
    private var open: [UInt64: LAContext] = [:]

    func start(_ id: UInt64) -> LAContext {
        let context = LAContext()
        lock.withLock { open[id] = context }
        return context
    }

    /// Nothing once it was taken back.
    func context(_ id: UInt64) -> LAContext? { lock.withLock { open[id] } }

    func end(_ id: UInt64) { lock.withLock { open.removeValue(forKey: id) }?.invalidate() }
}

let prompts = Prompts()

/// A Mac that keeps sign-ins for a server is mostly locked, so there the keys also work behind a locked screen, once its owner
/// has logged in after a start. Elsewhere they need an unlocked Mac.
nonisolated(unsafe) var worksWhileLocked = false
private var whenUsable: CFString {
    worksWhileLocked ? kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly : kSecAttrAccessibleWhenUnlockedThisDeviceOnly
}

@_cdecl("nb_touch_available")
public func available() -> Bool {
    SecureEnclave.isAvailable && LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
}

/// A key that asks takes any finger the Mac knows, or its password, so that a new finger or a closed lid locks nobody out.
func newKey(asks: Bool) throws -> SecureEnclave.P256.KeyAgreement.PrivateKey {
    var problem: Unmanaged<CFError>?
    let flags: SecAccessControlCreateFlags = asks ? [.privateKeyUsage, .userPresence] : [.privateKeyUsage]
    guard let access = SecAccessControlCreateWithFlags(nil, whenUsable, flags, &problem) else { throw problem!.takeRetainedValue() as Error }
    return try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
}

private func makeKey(asks: Bool, _ out: Out, _ size: Size) -> Int32 {
    do {
        let key = try newKey(asks: asks)
        give(key.publicKey.x963Representation + key.dataRepresentation, out, size)
        return done
    } catch { return fail(error, out, size) }
}

/// Makes a key. Gives the 65 bytes that seal for it, and after that what the Secure Enclave needs to find it again.
@_cdecl("nb_touch_make_key")
public func makeKey(_ out: Out, _ size: Size) -> Int32 { makeKey(asks: true, out, size) }

/// Makes a hardware-bound Secure Enclave key that opens without a Touch ID prompt, for sign-ins the owner explicitly
/// approved for hands-free agent use. It works on this Mac only, but there for any program of the same user.
@_cdecl("nb_touch_make_hands_free_key")
public func makeHandsFreeKey(_ out: Out, _ size: Size) -> Int32 { makeKey(asks: false, out, size) }

/// Waits for the owner's yes. It counts for as long as the context lives.
func ask(_ context: LAContext, _ reason: String) throws {
    context.localizedReason = reason
    let answered = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var problem: Error?
    context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) { _, error in
        problem = error
        answered.signal()
    }
    answered.wait()
    if let problem { throw problem }
}

/// What a sealed secret belongs to, from the label that seals it (`label` in `sign_ins.rs`). A prompt that shows this can't
/// open another one. Text that could hide a part of the prompt is refused.
struct Owner {
    let site, account: String
    var name: String { account.isEmpty ? site : "\(site) (\(account))" }

    init(_ label: String) throws {
        let parts = label.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        guard parts.count == 4, ["Password", "Passkey"].contains(parts[0]),
              (1...260).contains(parts[1].utf8.count), parts[1].utf8.allSatisfy({ (33...126).contains($0) })
        else { throw Problem("The name of this sign-in can't be shown safely, so it stays closed") }
        guard parts[2].unicodeScalars.count <= 200, isPlain(parts[2])
        else { throw Problem("The account saved for \(parts[1]) can't be shown safely, so it stays closed") }
        (site, account) = (parts[1], parts[2])
    }
}

/// Without marks that nobody sees, that turn the direction of the text, that start a new line or that pile up over other lines.
/// `can_be_shown` in `sign_ins.rs` refuses to save such an account.
func isPlain(_ text: String) -> Bool {
    var marks = 0
    return text.unicodeScalars.allSatisfy {
        let kind = $0.properties.generalCategory
        marks = [.nonspacingMark, .enclosingMark].contains(kind) ? marks + 1 : 0
        return marks <= 3 && !$0.properties.isDefaultIgnorableCodePoint && ![.control, .format, .lineSeparator, .paragraphSeparator, .privateUse].contains(kind)
    }
}

struct Item: Decodable { let sealed: Data, label: String }

/// Moves secrets from the key that asks to the one that doesn't, after the yes that `context` got.
func regrant(_ items: [Item], from keyBlob: Data, to handsFreeBlob: Data, _ context: LAContext) throws -> [Data] {
    let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: keyBlob, authenticationContext: context)
    // The receiver comes from the Secure Enclave too. A public key from a file could be anyone's.
    let receiver = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: handsFreeBlob).publicKey
    return try items.map { item in
        var secret = try opened(item.sealed, with: key, Data(item.label.utf8))
        defer { secret.resetBytes(in: 0..<secret.count) }
        return try sealFor(receiver, secret, Data((item.label + "\nhands_free").utf8))
    }
}

/// One yes for a list, which has to be short enough for the prompt to name all of it.
///     {"key": …, "to": …, "items": [{"sealed": …, "label": …}]}  ->  [the same secrets, sealed again]
@_cdecl("nb_touch_grant")
public func grant(_ prompt: UInt64, _ request: UnsafePointer<UInt8>, _ requestSize: Int, _ out: Out, _ size: Size) -> Int32 {
    struct Request: Decodable { let key: Data, to: Data, items: [Item] }
    let context = prompts.start(prompt)
    defer { prompts.end(prompt) }
    do {
        let asked = try JSONDecoder().decode(Request.self, from: data(request, requestSize))
        let names = try asked.items.map { try Owner($0.label).name }
        guard (1...12).contains(names.count) else { throw Problem("The prompt can't show this many sign-ins") }
        try ask(context, "let agents sign in without asking at " + names.joined(separator: ", "))
        give(try JSONEncoder().encode(regrant(asked.items, from: asked.key, to: asked.to, context)), out, size)
        return done
    } catch { return fail(error, out, size) }
}

/// Opens what `sealFor` made. `label` has to be the same.
func opened(_ sealed: Data, with key: SecureEnclave.P256.KeyAgreement.PrivateKey, _ label: Data) throws -> Data {
    let sender = sealed.prefix(65)
    let shared = try key.sharedSecretFromKeyAgreement(with: P256.KeyAgreement.PublicKey(x963Representation: sender))
    let box = try AES.GCM.SealedBox(combined: sealed.dropFirst(65))
    return try AES.GCM.open(box, using: symmetricKey(shared, sender), authenticating: label)
}

private func sealFor(_ receiver: P256.KeyAgreement.PublicKey, _ secret: Data, _ label: Data) throws -> Data {
    let once = P256.KeyAgreement.PrivateKey()
    let sender = once.publicKey.x963Representation
    let key = symmetricKey(try once.sharedSecretFromKeyAgreement(with: receiver), sender)
    return sender + (try AES.GCM.seal(secret, using: key, authenticating: label)).combined!
}

/// Needs no fingerprint. `label` has to be the same when it is opened.
@_cdecl("nb_touch_seal")
public func seal(
    _ publicKey: UnsafePointer<UInt8>, _ publicSize: Int, _ secret: UnsafePointer<UInt8>, _ secretSize: Int,
    _ label: UnsafePointer<UInt8>, _ labelSize: Int, _ out: Out, _ size: Size
) -> Int32 {
    do {
        let receiver = try P256.KeyAgreement.PublicKey(x963Representation: data(publicKey, publicSize))
        give(try sealFor(receiver, data(secret, secretSize), data(label, labelSize)), out, size)
        return done
    } catch { return fail(error, out, size) }
}

/// Asks for the fingerprint and waits for it. macOS puts the program's name before `reason`.
@_cdecl("nb_touch_open")
public func open(
    _ prompt: UInt64, _ keyBlob: UnsafePointer<UInt8>, _ keySize: Int, _ sealed: UnsafePointer<UInt8>, _ sealedSize: Int,
    _ label: UnsafePointer<UInt8>, _ labelSize: Int, _ reason: UnsafePointer<UInt8>, _ reasonSize: Int, _ out: Out, _ size: Size
) -> Int32 {
    let context = prompts.start(prompt)
    defer { prompts.end(prompt) }
    do {
        context.localizedReason = String(decoding: data(reason, reasonSize), as: UTF8.self)
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(
            dataRepresentation: data(keyBlob, keySize), authenticationContext: context)
        var secret = try opened(data(sealed, sealedSize), with: key, data(label, labelSize))
        give(secret, out, size)
        secret.resetBytes(in: 0..<secret.count)
        return done
    } catch { return fail(error, out, size) }
}

/// Opens a hands-free secret using the Secure Enclave key without showing a prompt.
@_cdecl("nb_touch_open_hands_free")
public func openHandsFree(
    _ keyBlob: UnsafePointer<UInt8>, _ keySize: Int, _ sealed: UnsafePointer<UInt8>, _ sealedSize: Int,
    _ label: UnsafePointer<UInt8>, _ labelSize: Int, _ out: Out, _ size: Size
) -> Int32 {
    do {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: data(keyBlob, keySize))
        var secret = try opened(data(sealed, sealedSize), with: key, data(label, labelSize))
        give(secret, out, size)
        secret.resetBytes(in: 0..<secret.count)
        return done
    } catch { return fail(error, out, size) }
}

/// Asks for the fingerprint as a yes, with nothing to open.
@_cdecl("nb_touch_confirm")
public func confirm(_ prompt: UInt64, _ reason: UnsafePointer<UInt8>, _ reasonSize: Int, _ out: Out, _ size: Size) -> Int32 {
    let context = prompts.start(prompt)
    defer { prompts.end(prompt) }
    do {
        try ask(context, String(decoding: data(reason, reasonSize), as: UTF8.self))
        return done
    } catch { return fail(error, out, size) }
}

@_cdecl("nb_touch_cancel")
public func cancel(_ prompt: UInt64) { prompts.end(prompt) }

/// Wipes and frees what one of these gave.
@_cdecl("nb_touch_free")
public func free(_ bytes: Bytes, _ size: Int) {
    memset_s(bytes, size, 0, size)
    bytes.deallocate()
}

/// Brings a program's windows to the front.
@_cdecl("nb_bring_forward")
public func bringForward(_ pid: Int32) -> Bool {
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows]) ?? false
}

/// 1 for a program that can show windows, 0 for one that only works in the background, and -1 for one that the Mac has not
/// heard from.
@_cdecl("nb_shows_windows")
public func showsWindows(_ pid: Int32) -> Int32 {
    NSRunningApplication(processIdentifier: pid).map { $0.activationPolicy == .prohibited ? 0 : 1 } ?? -1
}

/// Only an HTTPS internet password for the site the owner picked. A lookup without
/// an account returns names only. Never search other sites, ports or app secrets.
@_cdecl("nb_site_keychain")
public func siteKeychain(_ hostBytes: UnsafePointer<UInt8>, _ hostSize: Int,
                         _ nameBytes: UnsafePointer<UInt8>, _ nameSize: Int,
                         _ out: Out, _ size: Size) -> Int32 {
    let host = String(decoding: data(hostBytes, hostSize), as: UTF8.self)
    let account = String(decoding: data(nameBytes, nameSize), as: UTF8.self)
    guard !host.isEmpty else { return failed }
    var query: [CFString: Any] = [
        kSecClass: kSecClassInternetPassword, kSecAttrServer: host,
        kSecAttrProtocol: kSecAttrProtocolHTTPS, kSecReturnAttributes: true,
        kSecMatchLimit: kSecMatchLimitAll
    ]
    let context = LAContext()
    context.interactionNotAllowed = true
    query[kSecUseAuthenticationContext] = context
    if !account.isEmpty { query[kSecAttrAccount] = account }
    var found: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &found)
    guard status == errSecSuccess || status == errSecItemNotFound else {
        give(Data("Keychain could not check this site. Choose a password with AutoFill instead.".utf8), out, size)
        return failed
    }
    let rows = (found as? [[CFString: Any]] ?? []).filter { item in
        let port = (item[kSecAttrPort] as? NSNumber)?.intValue ?? 0
        return item[kSecAttrServer] as? String == host && (port == 0 || port == 443)
    }
    if account.isEmpty {
        let names = rows.compactMap { $0[kSecAttrAccount] as? String }.filter { !$0.isEmpty }
        guard let result = try? JSONEncoder().encode(Array(Set(names)).sorted()) else { return failed }
        give(result, out, size)
        return done
    }
    // The Mac owner approved this specific account before this call. Never
    // guess between two matching entries with different paths or realms.
    guard rows.count == 1, let match = rows.first, match[kSecAttrAccount] as? String == account else {
        give(Data("No unique Keychain login matches. Choose the password with AutoFill.".utf8), out, size)
        return failed
    }
    query[kSecMatchLimit] = kSecMatchLimitOne
    query[kSecReturnData] = true
    for key in [kSecAttrPort, kSecAttrPath, kSecAttrAuthenticationType, kSecAttrSecurityDomain] {
        query[key] = match[key]
    }
    context.interactionNotAllowed = false
    var item: CFTypeRef?
    let result = SecItemCopyMatching(query as CFDictionary, &item)
    if result == errSecUserCanceled { return refused }
    guard result == errSecSuccess, let kept = item as? [CFString: Any],
          kept[kSecAttrServer] as? String == host, kept[kSecAttrAccount] as? String == account,
          let secret = kept[kSecValueData] as? Data, !secret.isEmpty else {
        give(Data("The Mac could not open this login. Choose it with AutoFill instead.".utf8), out, size)
        return failed
    }
    give(secret, out, size)
    return done
}
