# Studio sessions

How several people dub one pack together. `crates/core/src/session.rs` implements
it; the planned Android app can be built from this description. This is version 1.

## Shape

- One participant is the host. Their app is the server, and everyone else connects
  to it directly. There is no central server and there are no accounts.
- The connection is TCP, then TLS (1.2 or 1.3), then a WebSocket with the path `/`.
- Text messages are JSON objects whose `type` names the message. Recordings are
  binary messages. Unknown messages are ignored.
- The host has the only true state and sends all of it after every change.

## Invitation

`trackcast1-` followed by base64url without padding of:

| Bytes | Content |
| --- | --- |
| 16 | A random secret, new for every session |
| 32 | SHA-256 of the host's certificate (DER) |
| rest | 1 to 12 addresses |

An address is one byte with `4` or `6`, then the 4 or 16 bytes of the IP address,
then the port as two bytes, the higher one first. The guest tries all of them at
once and keeps the first that works.

The certificate is self-signed and made anew for every session. The guest accepts
exactly the one with this fingerprint, and checks nothing else about it.

The host listens on TCP port 47110, or any free one if that is taken. If the user
wants friends from the internet to get in, the host asks the router for the port
with UPnP and gives it back at the end.

## Joining

The guest sends `hello` first:

```json
{"type": "hello", "version": 1, "secret": "…", "sha256": "…", "key": "…",
 "person": {"id": "…", "name": "Ann", "picture": "…"}}
```

- `secret` is the invitation's, as base64url.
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

`people` has everyone who ever took part, `online` those who are here. A take is the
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
| binary | An own recording |

The host ignores what is not allowed. Lines of a character that nobody has taken can
be recorded by everyone. The host's own user may release and delete anything.

## Recordings

A binary message is the length of a header as a 32-bit little-endian number, the
header, which is a take as JSON, and the WAV file: 16-bit PCM, mono, a 44-byte
header, 8 to 192 kHz, at most 180 seconds. The receiver checks the digest and the
format before keeping it.

A guest asks with `need` for whatever is in the state and not on its disk.

## Leaving

- The host ends the session with `{"type": "bye"}`.
- Both sides send a WebSocket ping every 8 seconds and give up after 30 seconds
  without a single byte.
- A guest who loses the connection tries again every 3 seconds, and then sends what
  was recorded in the meantime.
- Everyone keeps all recordings, so anybody can go on alone or as the next host.
