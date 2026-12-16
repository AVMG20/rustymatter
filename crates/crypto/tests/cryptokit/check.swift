import Foundation
import CryptoKit

// Opens what `cargo run -p rustymatter-crypto --example interop` printed, with CryptoKit, using the
// throwaway identities in ../cryptokit_vectors.json. Usage: check <interop.json> [vectors.json]
@main struct Check { static func main() throws {
    let args = CommandLine.arguments
    let interop = try JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: args[1]))) as! [String: String]
    let vectorsPath = args.count > 2 ? args[2] : URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("../cryptokit_vectors.json").path
    let vectors = try JSONSerialization.jsonObject(with: Data(contentsOf: URL(fileURLWithPath: vectorsPath))) as! [String: String]
    let dec = JSONDecoder()
    let alice = try dec.decode(Stored.self, from: Data(vectors["alice_blob"]!.utf8))
    let bob = try dec.decode(Stored.self, from: Data(vectors["bob_blob"]!.utf8))
    let alicePub = try dec.decode(DeviceKey.self, from: Data(vectors["alice_pub"]!.utf8))
    let bobPub = try dec.decode(DeviceKey.self, from: Data(vectors["bob_pub"]!.utf8))

    let e1 = try dec.decode(Envelope.self, from: Data(interop["env_thread_file"]!.utf8))
    precondition(e1.from == bobPub, "sender key")
    for reader in [alice, bob] {
        let c = try openMsg(e1, ch: "chan1", user: "bob_user", root: "root9", me: reader)
        precondition(c.t == "Hello from Rust \u{1F980} / \"quoted\"", "text")
        let f = c.f![0]
        precondition(f.id == "rustfileid" && f.name == "rust.txt" && f.mime == "text/plain" && f.w == nil, "file meta")
        let plain = try AES.GCM.open(AES.GCM.SealedBox(combined: Data(base64Encoded: interop["file_sealed"]!)!), using: SymmetricKey(data: Data(base64Encoded: f.key)!))
        precondition(String(data: plain, encoding: .utf8) == "file from rust \u{2713}" && Int64(plain.count) == f.size, "file")
    }
    if (try? openMsg(e1, ch: "chan1", user: "bob_user", root: "", me: alice)) != nil { fatalError("wrong root accepted") }
    let e2 = try dec.decode(Envelope.self, from: Data(interop["env_plain"]!.utf8))
    let c2 = try openMsg(e2, ch: "chan1", user: "bob_user", root: "", me: alice)
    precondition(c2.t == "plain" && c2.f == nil, "plain")
    print("CryptoKit opened and verified 2 Rust-sealed envelopes (text, thread, file)")

    // key transfer
    let t = try dec.decode(KeyTransfer.self, from: Data(interop["transfer"]!.utf8))
    let req = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: Data(base64Encoded: vectors["request_secret"]!)!)
    var rcpt = try HPKE.Recipient(privateKey: req, ciphersuite: suite, info: transferInfo, encapsulatedKey: Data(base64Encoded: t.enc)!)
    let blob = try rcpt.open(Data(base64Encoded: t.ct)!, authenticating: Data(t.to.utf8))
    let moved = try dec.decode(Stored.self, from: blob)
    precondition(moved.id == bob.id && moved.kx == bob.kx && moved.sk == bob.sk, "transfer")
    print("CryptoKit opened the Rust-sealed key transfer")

    // transfer code, fingerprint and safety number, as in docs/e2ee-format.md
    func groups(_ d: SHA256.Digest, _ n: Int) -> [String] {
        let b = Array(d)
        return (0..<n).map { i in
            let v = b[(i * 5)..<(i * 5 + 5)].reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
            return String(format: "%05llu", v % 100_000)
        }
    }
    let code = groups(SHA256.hash(data: Data(("swiftymost-transfer-v1\n" + t.to).utf8)), 4).joined(separator: " ")
    precondition(code == interop["transfer_code"]!, "transfer code")
    let fp = SHA256.hash(data: Data([bobPub, alicePub].map { "\($0.id) \($0.sk) \($0.kx)" }.sorted().joined(separator: "\n").utf8)).map { String(format: "%02x", $0) }.joined()
    precondition(fp == interop["fingerprint"]!, "fingerprint")
    func half(_ user: String, _ devices: [DeviceKey]) -> [String] {
        groups(SHA256.hash(data: Data((["swiftymost-safety-v1", user] + devices.map { "\($0.sk) \($0.kx)" }.sorted()).joined(separator: "\n").utf8)), 6)
    }
    let pair = [("bob_user", [bobPub]), ("alice_user", [alicePub])].sorted { $0.0 < $1.0 }
    let safety = (half(pair[0].0, pair[0].1) + half(pair[1].0, pair[1].1)).joined(separator: " ")
    precondition(safety == interop["safety_number"]!, "safety number")
    print("transfer code, fingerprint and safety number match")
} }
