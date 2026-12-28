# Studio sessions

How several people dub one pack together. `crates/core/src/session.rs` implements
it; the planned Android app can be built from this description. This is version 2.
Version 1 was only in a test build and needed an open port.

## Shape

- One participant is the host. Their app has the only true state and sends all of it
  after every change. Everyone else connects to the host. There are no accounts.
- Connections are made with [iroh](https://www.iroh.computer) 1.x (QUIC, with bindings
  for Kotlin). Both sides stay connected to a public relay, learn each other's
  addresses through it and then punch a hole through both routers, so that they talk
  directly. No port has to be opened. If that fails, the relay passes the data on. All
  of it is encrypted from end to end, so the relay cannot read it.
- iroh's port mapping (UPnP and the like) is left out on purpose.
- The relays and the directory are the free public ones of n0, the makers of iroh.
  They limit how much goes through, and can be replaced by own ones.

## Session code

Nine random characters out of `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, shown as
`K7P-4XQ-92T` and new for every session. Case, spaces and dashes do not matter; `O`
counts as `0`, and `I` and `L` as `1`.

Both sides compute 64 bytes with PBKDF2-HMAC-SHA256 from the nine characters in upper
case, the salt `trackcast session 2` and 600,000 rounds:

- The first 32 are the host's secret key in iroh. Its public key is where guests
  connect to. The host publishes under it in n0's directory which relay it is at, but
  no IP address.
- The other 32, as base64url without padding, are the `secret` in `hello`.

So everyone with the code could also pose as the host. Only give it to friends.

## Connection

The protocol name (ALPN) is `trackcast/2`. The guest opens one stream in both
directions. Every message on it is its length as a 32-bit little-endian number, then
one byte, `0` for a JSON object whose `type` names the message or `1` for a recording,
and then the content. The length counts that byte. Unknown messages are ignored.

Until the host has sent the first `state`, it takes at most 256 KiB in a message, so a
guest sends nothing but `hello` before that. Afterwards a message may have at most
69,185,536 bytes, and the header of a recording at most 4096.

## Joining

The guest sends `hello` first:

```json
{"type": "hello", "version": 2, "secret": "…", "sha256": "…", "key": "…",
 "person": {"id": "…", "name": "Ann", "picture": "…"}}
```

- `secret` comes from the session code, see above.
- `sha256` is the digest of the pack file, exactly as `sha256sum` prints it. Two
  exports of the same project are different files, so one person exports and shares
  the file.
- `key` is a random text that the guest's app keeps for itself. The host makes the
  person's `id` from it: the first 16 bytes of its SHA-256, in hex. An `id` that was
  sent is not believed, so nobody can pose as somebody else.
- `picture` is a small PNG in base64, at most 120,000 letters. It may be missing.

The host answers `{"type": "rejected", "reason": "…"}` and closes the connection, or
sends the first `state`. Reasons: `different_pack`, `wrong_code`, `version`, `full`,
`other`.

## State

```json
{"type": "state", "online": ["id", "…"], "board": {
  "people": [{"id": "…", "name": "Ann"}],
  "cast": {"0": "id of who speaks character 0"},
  "takes": {"7": {"id": "…", "clip": 7, "start_ms": 1200, "gain": 1.5,
                  "by": "id", "at": 1767000000}}}}
```

`people` has everyone who is here, speaks a character or has recorded something, and
`online` those who are here. A `picture` is only sent once over a connection, and again
when it changes: if it is missing, the guest keeps the one it knows. An empty text means
that there is none. The host may skip states, since the newest one says everything. A take is the
chosen recording of a line:

- `id` is the SHA-256 of its WAV file.
- `start_ms` is where the recording begins in the video, a little before the line.
- `gain` is how much to amplify it.
- `at` is when it was recorded, in Unix seconds. The later one wins.

## What a guest can send

| Message | Meaning |
| --- | --- |
| `{"type": "claim", "character": 0}` | Take a character that nobody has |
| `{"type": "release", "character": 0}` | Give an own character back |
| `{"type": "remove", "clip": 7}` | Delete an own recording |
| `{"type": "need", "takes": ["id"]}` | Ask for the sound of recordings |
| kind `1` | An own recording |

The host ignores what is not allowed. The host's own user may release and delete anything.

Only one person dubs a character at a time. If two claim it at once, the first one gets
it, which the next `state` tells both. An app only lets its user record a line after a
`state` in which the character is theirs. A recording for a character that somebody else
has is refused. While nobody has it, the host only takes a recording for a line without
one, or with an older one by the same person. So an app only gives a character back when
all own recordings were in a `state`. The exception for free characters is for what was
recorded before the session; nobody can replace the work of others that way.

## Recordings

The content is the length of a header as a 32-bit little-endian number, the
header, which is a take as JSON, and the WAV file: 16-bit PCM, mono, a 44-byte
header, 8 to 192 kHz, at most 180 seconds. The receiver checks the digest and the
format before keeping it.

A guest asks with `need` for whatever is in the state and not on its disk.

## Leaving

- The host ends the session with `{"type": "bye"}`.
- A guest can leave at any time by closing the connection. Their characters and recordings
  stay with the host. So that nothing is lost, the app waits until all own recordings were
  in a `state`. With the same code they can come back for what was recorded since.
- QUIC notices after about 30 seconds without a sign of life that somebody is gone.
- A guest who loses the connection tries again every 3 seconds, and then sends what
  was done in the meantime. What was in a `state` before and is not any more was removed
  by somebody, and is not sent again.
- What a guest recorded before joining only fills lines that have no recording yet or an
  older one of their own, so that joining never replaces the work of others. The app
  keeps the rest aside.
- The host answers a recording it does not take with `{"type": "refused", "take": "id"}`.
  That includes one that was deleted during the session, unless its `at` is newer.
- Everyone keeps all recordings, so anybody can go on alone or as the next host.
