# E2EE format (`swiftymost-e2ee-v1`)

Rustymatter encrypts direct and group messages in an existing Mattermost end-to-end encryption
format that other clients also use, so people on different clients can read each other's
encrypted messages. This document describes that format as Rustymatter implements it
(`crates/crypto`, app side in `src/e2ee`). The `swiftymost` prefix in prop names and domain
strings is part of the wire format and must be kept as is.

There is no server component: everything is stored in ordinary Mattermost posts and user props.
There is no ratchet and no forward secrecy. Every message gets a fresh symmetric key that is
wrapped once for each recipient device.

## 1. Names on the wire

| Thing | Value |
|---|---|
| Post prop with the envelope | `swiftymost_encrypted` (a string containing JSON) |
| Post `message` of an encrypted post | `🔒 Encrypted message.` (only shown by clients without E2EE; receivers detect encryption by the prop, never by this text) |
| User prop with the published devices | `swiftymost_encrypted` (a string containing JSON) |
| User props for key transfer | `swiftymost_key_request`, `swiftymost_key_transfer` |
| File name of an encrypted upload | `Encrypted file` |

Clients that cannot decrypt show the placeholder `message`. The envelope is the only source of the
text.

## 2. Primitives

| Purpose | Primitive | Parameters |
|---|---|---|
| Key agreement key (`kx`) | X25519 | raw 32-byte keys |
| Signing key (`sk`) | Ed25519 | raw 32-byte seed / public key |
| Message and file encryption | AES-256-GCM | random 12-byte nonce, no AAD, 16-byte tag; stored as `nonce ‖ ciphertext ‖ tag` |
| Key wrap, key transfer | HPKE (RFC 9180), base mode, single shot | KEM DHKEM(X25519, HKDF-SHA256) `0x0020`, KDF HKDF-SHA256 `0x0001`, AEAD ChaCha20-Poly1305 `0x0003`; no PSK; one message per context |
| Fingerprint, safety number, transfer code | SHA-256 | |

HPKE `info` strings (UTF-8, no terminator):

- message key wrap: `swiftymost-e2ee-v1 message key`
- key transfer: `swiftymost-e2ee-v1 key transfer`

Base64 is the standard alphabet **with** padding, decoded strictly (no whitespace, padding
required). The one exception is the device id, which is base64url without padding.

JSON key order is not significant and `/` may be escaped as `\/`. Nothing depends on the JSON
bytes: signatures cover field *values*, never serialized JSON.

## 3. Devices and published keys

### DeviceKey

```json
{"id": "kV3bXq9TzR-2mLcYw8NfAa", "kx": "<base64, 32 bytes>", "sk": "<base64, 32 bytes>"}
```

- `id`: 16 random bytes, base64url without padding (22 characters).
- `kx`: X25519 public key. `sk`: Ed25519 public key.

### Published devices (user prop `swiftymost_encrypted`)

```json
{"v": 1, "devices": [DeviceKey, …]}
```

Each user publishes the devices that can read their messages. Usually that is one device per
user: a user's other computers either receive the same keys by key transfer (§9) or add their own
DeviceKey to the list.

- Read: `POST /api/v4/users/ids` with the user ids, then `props.swiftymost_encrypted` of each user.
- Write: `PUT /api/v4/users/me/patch` with a `props` object. Mattermost replaces the whole `props`
  map on patch, so send the user's other props along. Removing the last device removes the prop.
- On start a client loads its identity, fetches its own published devices, and republishes only
  when its device is missing or differs. An unchanged list is never rewritten.
- Only publish on the profile of the user the keys belong to (check `GET /users/me` first).

## 4. Identity blob

A device's private identity is stored as JSON (Rustymatter: in the platform secret store; see
§11). The same JSON is the plaintext of a key transfer (§9).

| Field | Type | Meaning |
|---|---|---|
| `id` | string (22 chars) | device id |
| `kx` | string, base64 of 32 bytes | X25519 private key |
| `sk` | string, base64 of 32 bytes | Ed25519 private key (the seed) |
| `previous` | array of the same object, optional | older identities of this device, newest first |

`previous` is filled when a device adopts keys received from another device: messages sealed to
the old device id stay readable. To open an envelope, a device uses its current identity if the
envelope has a wrap for its id, otherwise the first previous identity that has one. Entries in
`previous` that fail to parse are dropped instead of failing the whole blob.

The public keys derived from the stored private keys must equal the published `kx`/`sk`.

## 5. Messages

### Envelope (post prop `swiftymost_encrypted`)

```json
{
  "v": 1,
  "from": {"id": "…", "kx": "…", "sk": "…"},
  "c": "<base64: nonce(12) ‖ AES-256-GCM ciphertext ‖ tag(16)>",
  "r": {"<device id>": "<base64: HPKE enc(32) ‖ HPKE ciphertext(48)>", …},
  "s": "<base64: Ed25519 signature, 64 bytes>"
}
```

### Content (plaintext of `c`)

```json
{"t": "<message text>", "f": [SealedFile, …]}
```

`f` is omitted when there are no attachments.

### Sealing

1. `key` = 32 random bytes.
2. `c` = base64(AES-256-GCM(`key`, random nonce, no AAD, JSON of Content) as `nonce ‖ ct ‖ tag`).
3. Recipients = every device of every conversation member (§8) plus the sender's own device. For
   each recipient device: `r[device.id]` = base64(`enc ‖ ct`), where `(enc, ct)` comes from a fresh
   HPKE sender context for `device.kx` with the message-key `info`, sealing the 32 key bytes with
   empty AAD. `enc` is 32 bytes and `ct` 48 bytes, so every wrap is 80 bytes.
4. `s` = base64(Ed25519 signature with the sender's `sk` over the signing input below).
5. `from` = the sender's DeviceKey, `v` = 1.

The post is created with `message` = the placeholder, `props.swiftymost_encrypted` = the envelope
JSON, the real `root_id`, and the `file_ids` of the encrypted uploads (§6).

### Signing input

The UTF-8 bytes of these lines, joined with a single `\n` (no trailing newline):

```
swiftymost-e2ee-v1
<channel id of the post>
<user id of the post's author>
<root id of the post; an empty line for a root post>
<from.id>
<from.kx, the base64 string as in the envelope>
<from.sk, the base64 string as in the envelope>
<c, the base64 string as in the envelope>
<device id>=<wrap, the base64 string as in the envelope>     one line per entry of r,
…                                                             sorted by device id (byte order)
```

- Use the strings exactly as they appear in the envelope: verify over the received base64 text;
  do not decode and re-encode.
- Channel, author and thread are bound by the signature only (the AEAD has no AAD). An envelope
  moved to another channel, author or thread fails verification. A reply is opened with its
  `root_id`, a root post with the empty string.
- The post id and timestamps are not bound.

### Opening

In this order:

1. If a pin exists for (author, `from.id`) and `from` differs from it in `id`, `kx` or `sk`:
   *bad signature*.
2. Decode `from.sk` and `s`, build the signing input from the post's channel id, author id and root
   id, and verify. Any failure: *bad signature*.
3. Look up `r[my device id]` (current or previous identity, §4). Missing or not base64: *not for
   this device*.
4. Wrap shorter than 33 bytes, or `c` not base64: *undecryptable*.
5. HPKE-open `wrap[32..]` with the encapsulated key `wrap[..32]`, the own `kx` private key, the
   message-key `info` and empty AAD; AES-GCM-open `c` with the result; JSON-decode the Content. Any
   failure: *undecryptable*.

`v` is not checked when opening.

### Failures

| Case | Meaning |
|---|---|
| no keys | a conversation member has no published devices; nothing is sent |
| keys changed | a pinned device id came with other keys (§7) |
| not for this device | the envelope has no wrap for this device |
| bad signature | the signature does not verify, or the sender differs from its pin |
| undecryptable | unwrapping, decryption or decoding failed |

## 6. Attachments

### SealedFile (inside Content `f`)

| Field | Type | Meaning |
|---|---|---|
| `id` | string | Mattermost file id of the uploaded ciphertext |
| `name` | string | original file name |
| `mime` | string, optional | original MIME type |
| `size` | integer | plaintext size in bytes |
| `w`, `h` | integer, optional | pixel size, for images |
| `key` | string | base64 of the 32-byte AES-256-GCM key of this file |

### Flow

1. For each file: a fresh 32-byte key; the upload is AES-256-GCM(key, random nonce, no AAD, file
   data) as `nonce(12) ‖ ciphertext ‖ tag(16)`, so plaintext size + 28 bytes.
2. The ciphertext is uploaded like a normal attachment, with the file name `Encrypted file` (no
   extension; the server reports no MIME type).
3. The post lists the uploaded file ids as usual (`file_ids`), and the Content lists one SealedFile
   per attachment with the matching `id`.
4. A reader downloads `GET /api/v4/files/<id>` and decrypts it with the SealedFile's key.

The server has no thumbnails or previews of these files; `w`/`h` let a client lay out an image
before the download finishes.

## 7. Trust: pins, verified marks, safety numbers

### Pins (trust on first use, per device id)

Pins are stored per account as JSON `{"<user id>/<device id>": DeviceKey, …}`, including the local
user's own device.

- No pin for `<user>/<device id>`: store this DeviceKey; accept.
- Pin present and equal in `id`, `kx` and `sk`: accept.
- Pin present and different: refuse (*keys changed*); the pin is kept.

A device id never seen before is accepted and pinned silently, including a new device of a known
user. Only a known device id with other keys is refused.

- Receiving: the pin for (post author, `from.id`), if any, is enforced while opening (§5); after a
  successful open the sender's device is pinned, and a conflict is reported as *keys changed*.
- Sending: every device of every recipient is pinned first; a conflict aborts the send.

### Fingerprint and verified mark

```
lines       = for each device: "<id> <sk base64> <kx base64>"      (sk before kx)
fingerprint = lowercase hex of SHA-256( sorted(lines) joined with "\n" )
```

Marking a user as verified stores `user id → fingerprint` of their current published devices. The
mark holds while the fingerprint of their current devices equals the stored value, so it lapses on
its own when their device list changes.

### Safety number

```
half(user id, devices):
    lines  = ["swiftymost-safety-v1", user id] + sorted(for each device: "<sk base64> <kx base64>")
    digest = SHA-256( lines joined with "\n" )
    6 groups: for i in 0..<6: big-endian 40-bit integer of digest[5i ..< 5i+5], mod 100000,
              written as 5 digits with leading zeros

safety number = half(A) + half(B), the two users ordered by user id ascending,
                12 groups joined with " "
```

Device ids are not part of it. Both users see the same 60 digits; when they match, each can mark
the other as verified.

## 8. Which conversations, which recipients

- Only direct and group messages are encrypted; channels never are.
- Each conversation has a remembered choice (`channel id → bool`), changed with the lock in the
  composer. Without a choice, a conversation is encrypted when every member publishes devices.
- A per-device switch turns encryption off altogether. Turning it off removes this device from the
  published list (the prop is removed when the list becomes empty); turning it on publishes it
  again.
- Recipients: for a direct message the two user ids in the channel name (`<id>__<id>`); for a group
  message the channel members from the server. The local user is always included.
- The published devices of every recipient are fetched. A user without devices aborts the send
  with *no keys*: a message is never sent that some members cannot read.

## 9. Key transfer between a user's devices

Three user props on the user's **own** profile carry the exchange.

### KeyRequest (`swiftymost_key_request`)

```json
{"v": 1, "pub": "<base64 X25519 public key, ephemeral>", "name": "<device name>", "at": 1765812345.67}
```

`name` is a human name for the new device (for example the computer's name, or `Another Mac`).
`at` is seconds since 1970 as a number. Existing devices ignore requests older than 600 seconds.

### KeyTransfer (`swiftymost_key_transfer`)

```json
{"v": 1, "to": "<the request's pub>", "enc": "<base64, 32 bytes>", "ct": "<base64>"}
```

- HPKE sender context for the public key in `to`, with the key-transfer `info`.
- Plaintext: the identity blob (§4), `previous` included.
- AAD: the UTF-8 bytes of the `to` string.

### Transfer code

```
digest = SHA-256( "swiftymost-transfer-v1\n" + <pub string> )
code   = 4 groups of 5 digits from digest[0..<20], grouped as in the safety number, joined with " "
```

### Flow

1. New device: generate an ephemeral X25519 key, write the KeyRequest, show the transfer code,
   watch its own props.
2. Existing device: sees a request younger than 600 s on its own user, shows the device name and
   the code. Approve: write the KeyTransfer. Decline: clear the request.
3. New device: open the transfer with its ephemeral private key, adopt the identity (keeping its
   own previous identity in `previous` for reading), clear both props.
4. Alternative: the new device keeps separate keys, creates its own identity and adds its
   DeviceKey to the published list.

## 10. Edits

An encrypted post stays encrypted when it is edited, whatever the composer lock says; a plain post
stays plain.

1. The editing device opens the current envelope. If that fails, it does not offer the edit
   (resealing would lose the attachment keys).
2. It seals the new text as a new message (§5) with a **fresh message key**, to the conversation's
   **current** members and their current devices, signed with the post's channel id, the local user
   id and the post's root id. The Content keeps the old `f` entries: attachments are not uploaded
   again.
3. `PUT /api/v4/posts/<id>/patch` with `{"message": <placeholder>, "props": {"swiftymost_encrypted": <new envelope>}}`.
   Mattermost replaces the post's props with this object, and `file_ids` stay as they were.

Server behaviour to expect (Mattermost 12): `message` does not change, so `edit_at` stays 0 and no
"edited" mark appears; `update_at` does change, so readers should re-open the envelope when a
post's `update_at` or props change. The edit history keeps the old envelopes, readable by every
device they were sealed to.

## 11. Local storage

The format leaves local storage to each client. Rustymatter keeps the identity blob (§4) in the
platform secret store, service `Rustymatter.e2ee-device`, account `<server url>|<user id>` (server
URL without a trailing slash): the login Keychain on macOS, the Secret Service on Linux, the
Credential Manager on Windows. Pins, verified marks, per-conversation choices and the device switch
(public data only) are kept in a `0600` JSON file in the app's data directory.

To keep using the keys of another client of the format, paste its identity blob in Settings ▸
Encryption ▸ Paste key… (the §4 JSON as is, or the same bytes as hex), or move the keys with a key
transfer (§9); either way the contacts see no new device. Copy key… exports
`rustymatter-key-v1:<standard base64 of the blob>`, which Paste key… also takes.

Development and test servers (`127.0.0.1`, `localhost`, `::1`, or the `RUSTYMATTER_DEV_*`
variables) always use generated identities in `0600` files, never the secret store.

## 12. Tests

- `crates/crypto/src/tests.rs`: seal/open round trips, signing input, pins, fingerprints, safety
  numbers, key transfer, the HPKE test vector A.2.1 of RFC 9180.
- `crates/crypto/tests/cryptokit/`: the same format written with Apple CryptoKit, to check that
  envelopes and key transfers sealed by either side open on the other
  (`cryptokit_vectors.json`, `examples/interop.rs`, `check.swift`; throwaway keys only).
- `src/e2ee/live_tests.rs`: end-to-end against the local Docker server (two users, files, thread
  replies, edits).
