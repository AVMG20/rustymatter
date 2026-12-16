import Foundation
import CryptoKit

// The E2EE format (docs/e2ee-format.md) written with Apple CryptoKit, used to cross-check the Rust crate.
let suite = HPKE.Ciphersuite.Curve25519_SHA256_ChachaPoly
let info = Data("swiftymost-e2ee-v1 message key".utf8)
let transferInfo = Data("swiftymost-e2ee-v1 key transfer".utf8)

struct Stored: Codable { var id: String; var kx: Data; var sk: Data; var previous: [Stored]? }
struct DeviceKey: Codable, Hashable { var id: String; var kx: String; var sk: String }
struct SealedFile: Codable { var id: String; var name: String; var mime: String?; var size: Int64; var w: Int?; var h: Int?; var key: String }
struct Content: Codable { var t: String; var f: [SealedFile]? }
struct Envelope: Codable { var v: Int; var from: DeviceKey; var c: String; var r: [String: String]; var s: String }
struct KeyTransfer: Codable { var v: Int; var to: String; var enc: String; var ct: String }

func signed(_ ch: String, _ user: String, _ root: String, _ from: DeviceKey, _ c: String, _ r: [String: String]) -> Data {
    let lines = ["swiftymost-e2ee-v1", ch, user, root, from.id, from.kx, from.sk, c] + r.keys.sorted().map { $0 + "=" + r[$0]! }
    return Data(lines.joined(separator: "\n").utf8)
}

func sealMsg(_ text: String, files: [SealedFile], ch: String, user: String, root: String, to: [DeviceKey], me: Stored) throws -> Envelope {
    let kx = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: me.kx)
    let sk = try Curve25519.Signing.PrivateKey(rawRepresentation: me.sk)
    let key = SymmetricKey(size: .bits256)
    let plain = try JSONEncoder().encode(Content(t: text, f: files.isEmpty ? nil : files))
    let c = try AES.GCM.seal(plain, using: key).combined!.base64EncodedString()
    let mine = DeviceKey(id: me.id, kx: kx.publicKey.rawRepresentation.base64EncodedString(), sk: sk.publicKey.rawRepresentation.base64EncodedString())
    var r: [String: String] = [:]
    for d in Set(to + [mine]) {
        let pk = try Curve25519.KeyAgreement.PublicKey(rawRepresentation: Data(base64Encoded: d.kx)!)
        var sender = try HPKE.Sender(recipientKey: pk, ciphersuite: suite, info: info)
        let ct = try sender.seal(key.withUnsafeBytes { Data($0) })
        r[d.id] = (sender.encapsulatedKey + ct).base64EncodedString()
    }
    let s = try sk.signature(for: signed(ch, user, root, mine, c, r)).base64EncodedString()
    return Envelope(v: 1, from: mine, c: c, r: r, s: s)
}

func openMsg(_ e: Envelope, ch: String, user: String, root: String, me: Stored) throws -> Content {
    let pk = try Curve25519.Signing.PublicKey(rawRepresentation: Data(base64Encoded: e.from.sk)!)
    guard pk.isValidSignature(Data(base64Encoded: e.s)!, for: signed(ch, user, root, e.from, e.c, e.r)) else { throw NSError(domain: "badSignature", code: 1) }
    guard let w = e.r[me.id].flatMap({ Data(base64Encoded: $0) }) else { throw NSError(domain: "notForThisDevice", code: 2) }
    let kx = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: me.kx)
    var rcpt = try HPKE.Recipient(privateKey: kx, ciphersuite: suite, info: info, encapsulatedKey: w.prefix(32))
    let key = try rcpt.open(w.dropFirst(32))
    let plain = try AES.GCM.open(AES.GCM.SealedBox(combined: Data(base64Encoded: e.c)!), using: SymmetricKey(data: key))
    return try JSONDecoder().decode(Content.self, from: plain)
}
