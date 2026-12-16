import Foundation
import CryptoKit
func newStored() -> Stored {
    var b = [UInt8](repeating: 0, count: 16); _ = SecRandomCopyBytes(kSecRandomDefault, 16, &b)
    let id = Data(b).base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    return Stored(id: id, kx: Curve25519.KeyAgreement.PrivateKey().rawRepresentation, sk: Curve25519.Signing.PrivateKey().rawRepresentation, previous: nil)
}
func pub(_ s: Stored) -> DeviceKey {
    DeviceKey(id: s.id, kx: try! Curve25519.KeyAgreement.PrivateKey(rawRepresentation: s.kx).publicKey.rawRepresentation.base64EncodedString(), sk: try! Curve25519.Signing.PrivateKey(rawRepresentation: s.sk).publicKey.rawRepresentation.base64EncodedString())
}
@main struct Gen { static func main() throws {
    let alice = newStored(), bob = newStored()
    let enc = JSONEncoder()
    var out: [String: String] = [:]
    out["alice_blob"] = String(data: try enc.encode(alice), encoding: .utf8)
    out["bob_blob"] = String(data: try enc.encode(bob), encoding: .utf8)
    out["alice_pub"] = String(data: try enc.encode(pub(alice)), encoding: .utf8)
    out["bob_pub"] = String(data: try enc.encode(pub(bob)), encoding: .utf8)
    // message with a file, in a thread
    let fileKey = SymmetricKey(size: .bits256)
    let filePlain = Data("hello file \u{1F512}".utf8)
    let fileSealed = try AES.GCM.seal(filePlain, using: fileKey).combined!
    let file = SealedFile(id: "fileid1234567890abcdefghij", name: "note.txt", mime: "text/plain", size: Int64(filePlain.count), w: nil, h: nil, key: fileKey.withUnsafeBytes { Data($0) }.base64EncodedString())
    out["file_sealed"] = fileSealed.base64EncodedString()
    out["file_plain"] = filePlain.base64EncodedString()
    let e1 = try sealMsg("Hallo Bob \u{1F44B} / test", files: [file], ch: "chan1", user: "alice_user", root: "root1", to: [pub(bob)], me: alice)
    out["env_thread_file"] = String(data: try enc.encode(e1), encoding: .utf8)
    let e2 = try sealMsg("abc", files: [], ch: "chan1", user: "alice_user", root: "", to: [pub(bob)], me: alice)
    out["env_plain"] = String(data: try enc.encode(e2), encoding: .utf8)
    // key transfer of alice's identity to a request key
    let req = Curve25519.KeyAgreement.PrivateKey()
    let to = req.publicKey.rawRepresentation.base64EncodedString()
    var sender = try HPKE.Sender(recipientKey: req.publicKey, ciphersuite: suite, info: transferInfo)
    let ct = try sender.seal(try enc.encode(alice), authenticating: Data(to.utf8))
    out["transfer"] = String(data: try enc.encode(KeyTransfer(v: 1, to: to, enc: sender.encapsulatedKey.base64EncodedString(), ct: ct.base64EncodedString())), encoding: .utf8)
    out["request_secret"] = req.rawRepresentation.base64EncodedString()
    print(String(data: try JSONSerialization.data(withJSONObject: out, options: [.prettyPrinted, .sortedKeys]), encoding: .utf8)!)
} }
