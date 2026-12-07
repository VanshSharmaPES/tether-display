import XCTest
@testable import TetherCore

final class ProtocolTests: XCTestCase {
    private func roundtrip(_ m: Msg, file: StaticString = #filePath, line: UInt = #line) throws {
        var p = FrameParser()
        p.append(m.encode())
        XCTAssertEqual(try p.next(), m, file: file, line: line)
        XCTAssertNil(try p.next(), file: file, line: line)
    }

    func testAllMessagesRoundtrip() throws {
        try roundtrip(.config(version: 1, width: 2160, height: 1620, fps: 60))
        try roundtrip(.video(seq: 7, flags: flagKeyframe, captureUs: 1, encodedUs: .max, sendUs: 3,
                             data: Data([0, 0, 0, 1, 0x67, 1, 2, 3])))
        try roundtrip(.video(seq: 0, flags: 0, captureUs: 0, encodedUs: 0, sendUs: 0, data: Data()))
        try roundtrip(.pong(clientUs: 5, hostUs: 6))
        try roundtrip(.ping(clientUs: 42))
        try roundtrip(.keyframeRequest)
        var s = Stats()
        s.fpsX10 = 600; s.encodeUs = 1; s.queueUs = 2; s.transferUs = 3; s.decodeUs = 4
        s.displayUs = 5; s.totalUs = 6; s.totalMaxUs = 7; s.dropped = 8
        try roundtrip(.stats(s))
        try roundtrip(.touch([TouchPoint(slot: 0, down: true, x: 0, y: coordMax), TouchPoint(slot: 9, down: false, x: 1234, y: 5678)]))
        try roundtrip(.touch([]))
        var p = Pen()
        p.touching = true; p.inRange = true; p.x = 1; p.y = 2; p.pressure = 65535; p.tiltX = -90; p.tiltY = 45
        try roundtrip(.pen(p))
        try roundtrip(.pen(Pen()))
    }

    /// Same vectors as the Rust test for Touch/Pen.
    func testInputWireLayoutMatchesRust() {
        var p = Pen()
        p.touching = true; p.inRange = true; p.x = 0x0102; p.y = 0x0304; p.pressure = 0x0506; p.tiltX = -1; p.tiltY = 2
        XCTAssertEqual(Msg.pen(p).encode(), [0, 0, 0, 10, 33, 3, 1, 2, 3, 4, 5, 6, 0xff, 2])
        XCTAssertEqual(Msg.touch([TouchPoint(slot: 2, down: true, x: 0x0a0b, y: 0x0c0d)]).encode(),
                       [0, 0, 0, 8, 32, 1, 2, 1, 0x0a, 0x0b, 0x0c, 0x0d])
    }

    /// Same byte vectors as `wire_layout_is_stable` in proto/src/lib.rs.
    func testWireLayoutMatchesRust() {
        XCTAssertEqual(Msg.ping(clientUs: 0x0102030405060708).encode(), [0, 0, 0, 9, 16, 1, 2, 3, 4, 5, 6, 7, 8])
        XCTAssertEqual(Msg.config(version: 1, width: 2160, height: 1620, fps: 60).encode(),
                       [0, 0, 0, 9, 1, 0, 1, 0x08, 0x70, 0x06, 0x54, 0, 60])
    }

    func testParserHandlesArbitraryChunking() throws {
        var stream = Msg.keyframeRequest.encode()
        stream += Msg.ping(clientUs: 9).encode()
        stream += Msg.video(seq: 1, flags: 0, captureUs: 2, encodedUs: 3, sendUs: 4, data: Data(repeating: 0xAB, count: 1000)).encode()
        var p = FrameParser()
        var out: [Msg] = []
        for byte in stream { // worst case: one byte at a time
            p.append([byte])
            while let m = try p.next() { out.append(m) }
        }
        XCTAssertEqual(out.count, 3)
        XCTAssertEqual(out[0], .keyframeRequest)
        XCTAssertEqual(out[1], .ping(clientUs: 9))
    }

    func testRejectsGarbage() {
        func fails(_ bytes: [UInt8]) -> Bool {
            var p = FrameParser()
            p.append(bytes)
            return (try? p.next()) == nil
        }
        XCTAssertTrue(fails([0, 0, 0, 0]), "zero length")
        XCTAssertTrue(fails([0xff, 0xff, 0xff, 0xff]), "huge length")
        XCTAssertTrue(fails([0, 0, 0, 1, 99]), "unknown kind")
        XCTAssertTrue(fails([0, 0, 0, 3, 16, 0, 0]), "truncated ping")
    }

    func testSpanNeverUnderflows() {
        XCTAssertEqual(span(from: 100, to: 250), 150)
        XCTAssertEqual(span(from: 250, to: 100), 0, "clock-sync jitter must not wrap around")
        XCTAssertEqual(span(from: .max, to: 0), 0)
        var total: UInt64 = .max - 10
        total += span(from: 5, to: 3) // used to be `3 &- 5` -> huge -> overflow trap
        XCTAssertEqual(total, .max - 10)
    }

    func testClockSyncPrefersLowestRtt() {
        var c = ClockSync()
        XCTAssertNil(c.offsetUs)
        c.add(t0Client: 10_000, t1Host: 11_050, t3Client: 10_100)
        c.add(t0Client: 20_000, t1Host: 21_100, t3Client: 25_000)
        XCTAssertEqual(c.bestRttUs, 100)
        XCTAssertEqual(c.offsetUs, 1000)
        XCTAssertEqual(c.hostToClient(51_000), 50_000)
    }
}
