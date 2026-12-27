# Studio sessions (plan)

Nothing here is implemented yet, apart from the SHA-256 fingerprint. It is
written down so the desktop app and the Kotlin Android app can be built against
the same idea.

## Shape

- One participant is the host. Their app is the server, and everyone else
  connects to it directly. There is no central server and there are no accounts.
- Messages are JSON over WebSocket, which both Rust and Kotlin have mature
  libraries for. Recordings are sent as binary messages.
- A participant is a name and a small picture, sent when joining.

## Joining

1. The guest sends `hello` with the protocol version, name, picture and the
   SHA-256 of their pack file.
2. The host compares the digest with their own. If it differs, the host answers
   `rejected` with the reason `different_pack` and closes the connection.
3. Otherwise the host answers `welcome` with the participants, who voices which
   character, and which lines are recorded.

The digest covers the bytes of the pack file, exactly as `sha256sum` prints it.
Two exports of the same project are different files, so one person exports and
shares the file.

The digest shows that two people have the same file. It does not prove who they
are, so a session will also need a join code.

## Still open

- Reaching a host behind a home router: port forwarding, a VPN, or hole punching
- The codec for recorded lines (Opus is the likely choice)
- What happens to a session when its host leaves
