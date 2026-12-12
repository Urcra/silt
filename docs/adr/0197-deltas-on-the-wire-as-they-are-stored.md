# 0197: Deltas on the wire as they are stored

- Status: proposed
- Date: 2026-12-12
- Builds on: [ADR 0009](0009-sync-and-handoff.md), [ADR 0016](0016-untrusted-peer-content.md), [ADR 0183](0183-the-server-holds-the-rooms-in-use.md)

## Context
A push carried its deltas as JSON (`PushRequest`), and a pull answered with JSON (`PullReply`). Both ends store deltas in their postcard encoding (`silt_log::encode_stored`). So the server decoded JSON only to encode it again, and a device did the reverse. A transcript line is itself JSON, so it travels escaped inside JSON, larger than as stored. With the server's writer no longer holding pushes behind each other (ADR 0183, #743), a first push was suspected to be bound by that decoding (#748).

## Decision
**A push's body and a pull's answer can be deltas in their stored encoding** (`silt_proto::deltas`, media type `application/x-silt-deltas`): one byte naming the encoding, then frames. A push's frame is a delta's length as a little-endian `u32`, then the delta; a pull's frame puts its `seq` first, as a little-endian `u64`. Every length is checked against what's left of the body, since what a peer sends is untrusted (ADR 0016).

The daemon pushes that encoding and asks for it with `Accept`. The server reads a push by its `Content-Type` and answers a pull in the encoding asked for, so JSON callers, its tests among them, are unchanged. `PROTOCOL` is 32, so an older server refuses the new daemon cleanly rather than failing to read its pushes.

## Consequences
- Every machine and the server update together.
- On the `ci` scale's first push (`multi.push.first`, a 4-core cloud session with the client on the same machine), it measured no gain: 11.1–12.0 s, against 11.4–12.2 s with JSON. The server's ~17 s of CPU over it splits about evenly between SQLite (storing the deltas and the index's rows) and the index's own work (reading every transcript line for history and search), neither of which JSON decoding was. What it saves is bytes on a real network, and decoding on a device's pulls, which that bench doesn't measure.
- A device could later push the bytes it stores without encoding them again; the format allows it.
