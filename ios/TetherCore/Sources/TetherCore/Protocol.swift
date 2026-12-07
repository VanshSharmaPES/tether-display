// Swift mirror of proto/src/lib.rs. Keep the two in lock-step: the byte
// vectors in ProtocolTests.swift are the same ones the Rust tests pin.
//
// Every message: [u32 BE length of (kind + payload)] [u8 kind] [payload].
// All integers big-endian. Timestamps are microseconds on the sender's
// monotonic clock; ClockSync maps host time to iPad time.

import Foundation

public let defaultPort: UInt16 = 27183
public let protocolVersion: UInt16 = 1
public let maxMessage = 4 << 20
public let flagKeyframe: UInt8 = 1

enum Kind {
    static let config: UInt8 = 1
    static let video: UInt8 = 2
    static let pong: UInt8 = 3
    static let ping: UInt8 = 16
    static let keyframeRequest: UInt8 = 17
    static let stats: UInt8 = 18
    static let touch: UInt8 = 32
    static let pen: UInt8 = 33
}

/// Input coordinates: 0 = left/top edge of the streamed output, 65535 = right/bottom.
public let coordMax: UInt16 = .max

public struct TouchPoint: Equatable {
    public var slot: UInt8
    public var down: Bool
    public var x: UInt16
    public var y: UInt16
    public init(slot: UInt8, down: Bool, x: UInt16, y: UInt16) {
        self.slot = slot; self.down = down; self.x = x; self.y = y
    }
}

public struct Pen: Equatable {
    public var touching = false
    public var inRange = false
    public var x: UInt16 = 0
    public var y: UInt16 = 0
    public var pressure: UInt16 = 0
    public var tiltX: Int8 = 0
    public var tiltY: Int8 = 0
    public init() {}
}

public struct Stats: Equatable {
    public var fpsX10: UInt16 = 0
    public var encodeUs: UInt32 = 0
    public var queueUs: UInt32 = 0
    public var transferUs: UInt32 = 0
    public var decodeUs: UInt32 = 0
    public var displayUs: UInt32 = 0
    public var totalUs: UInt32 = 0
    public var totalMaxUs: UInt32 = 0
    public var dropped: UInt32 = 0
    public init() {}
}

public enum Msg: Equatable {
    case config(version: UInt16, width: UInt16, height: UInt16, fps: UInt16)
    case video(seq: UInt32, flags: UInt8, captureUs: UInt64, encodedUs: UInt64, sendUs: UInt64, data: Data)
    case pong(clientUs: UInt64, hostUs: UInt64)
    case ping(clientUs: UInt64)
    case keyframeRequest
    case stats(Stats)
    case touch([TouchPoint])
    case pen(Pen)

    public func encode() -> [UInt8] {
        var b: [UInt8] = [0, 0, 0, 0]
        switch self {
        case let .config(version, width, height, fps):
            b.append(Kind.config)
            for v in [version, width, height, fps] { b.put(v) }
        case let .video(seq, flags, captureUs, encodedUs, sendUs, data):
            b.append(Kind.video)
            b.put(seq)
            b.append(flags)
            for v in [captureUs, encodedUs, sendUs] { b.put(v) }
            b.append(contentsOf: data)
        case let .pong(clientUs, hostUs):
            b.append(Kind.pong)
            b.put(clientUs)
            b.put(hostUs)
        case let .ping(clientUs):
            b.append(Kind.ping)
            b.put(clientUs)
        case .keyframeRequest:
            b.append(Kind.keyframeRequest)
        case let .touch(points):
            b.append(Kind.touch)
            b.append(UInt8(points.count))
            for p in points {
                b.append(p.slot)
                b.append(p.down ? 1 : 0)
                b.put(p.x)
                b.put(p.y)
            }
        case let .pen(p):
            b.append(Kind.pen)
            b.append((p.touching ? 1 : 0) | (p.inRange ? 2 : 0))
            b.put(p.x)
            b.put(p.y)
            b.put(p.pressure)
            b.append(UInt8(bitPattern: p.tiltX))
            b.append(UInt8(bitPattern: p.tiltY))
        case let .stats(s):
            b.append(Kind.stats)
            b.put(s.fpsX10)
            for v in [s.encodeUs, s.queueUs, s.transferUs, s.decodeUs, s.displayUs, s.totalUs, s.totalMaxUs, s.dropped] {
                b.put(v)
            }
        }
        let len = UInt32(b.count - 4)
        b[0] = UInt8(len >> 24); b[1] = UInt8(len >> 16 & 0xff); b[2] = UInt8(len >> 8 & 0xff); b[3] = UInt8(len & 0xff)
        return b
    }

    /// Parse one body (kind byte + payload, without the length prefix).
    public static func decode(_ body: ArraySlice<UInt8>) throws -> Msg {
        var r = Reader(body)
        let kind = try r.u8()
        switch kind {
        case Kind.config:
            return .config(version: try r.u16(), width: try r.u16(), height: try r.u16(), fps: try r.u16())
        case Kind.video:
            return .video(seq: try r.u32(), flags: try r.u8(), captureUs: try r.u64(), encodedUs: try r.u64(),
                          sendUs: try r.u64(), data: Data(r.rest()))
        case Kind.pong:
            return .pong(clientUs: try r.u64(), hostUs: try r.u64())
        case Kind.ping:
            return .ping(clientUs: try r.u64())
        case Kind.keyframeRequest:
            return .keyframeRequest
        case Kind.stats:
            var s = Stats()
            s.fpsX10 = try r.u16()
            s.encodeUs = try r.u32(); s.queueUs = try r.u32(); s.transferUs = try r.u32()
            s.decodeUs = try r.u32(); s.displayUs = try r.u32(); s.totalUs = try r.u32()
            s.totalMaxUs = try r.u32(); s.dropped = try r.u32()
            return .stats(s)
        case Kind.touch:
            let n = try r.u8()
            var points: [TouchPoint] = []
            for _ in 0..<n {
                points.append(TouchPoint(slot: try r.u8(), down: try r.u8() != 0, x: try r.u16(), y: try r.u16()))
            }
            return .touch(points)
        case Kind.pen:
            let flags = try r.u8()
            var p = Pen()
            p.touching = flags & 1 != 0
            p.inRange = flags & 2 != 0
            p.x = try r.u16(); p.y = try r.u16(); p.pressure = try r.u16()
            p.tiltX = Int8(bitPattern: try r.u8()); p.tiltY = Int8(bitPattern: try r.u8())
            return .pen(p)
        default:
            throw ProtocolError.unknownKind(kind)
        }
    }
}

public enum ProtocolError: Error, Equatable {
    case badLength(Int)
    case unknownKind(UInt8)
    case truncated
}

/// Incremental parser: feed it whatever the socket returned, pull messages out.
public struct FrameParser {
    private var buf: [UInt8] = []
    private var start = 0

    public init() {}

    public mutating func append(_ bytes: UnsafeRawBufferPointer) {
        buf.append(contentsOf: bytes)
    }

    public mutating func append(_ bytes: [UInt8]) {
        buf.append(contentsOf: bytes)
    }

    /// Next complete message, nil if more bytes are needed.
    public mutating func next() throws -> Msg? {
        let avail = buf.count - start
        guard avail >= 4 else { compact(); return nil }
        let len = Int(buf[start]) << 24 | Int(buf[start + 1]) << 16 | Int(buf[start + 2]) << 8 | Int(buf[start + 3])
        guard len > 0, len <= maxMessage else { throw ProtocolError.badLength(len) }
        guard avail >= 4 + len else { compact(); return nil }
        let body = buf[(start + 4)..<(start + 4 + len)]
        start += 4 + len
        return try Msg.decode(body)
    }

    /// Drop consumed bytes once they make up most of the buffer (cheap amortized).
    private mutating func compact() {
        if start > 0 && start * 2 >= buf.count {
            buf.removeFirst(start)
            start = 0
        }
    }
}

struct Reader {
    var s: ArraySlice<UInt8>
    init(_ s: ArraySlice<UInt8>) { self.s = s }
    mutating func take(_ n: Int) throws -> ArraySlice<UInt8> {
        guard s.count >= n else { throw ProtocolError.truncated }
        let out = s.prefix(n)
        s = s.dropFirst(n)
        return out
    }
    mutating func u8() throws -> UInt8 { try take(1).first! }
    mutating func u16() throws -> UInt16 { try take(2).reduce(0) { $0 << 8 | UInt16($1) } }
    mutating func u32() throws -> UInt32 { try take(4).reduce(0) { $0 << 8 | UInt32($1) } }
    mutating func u64() throws -> UInt64 { try take(8).reduce(0) { $0 << 8 | UInt64($1) } }
    mutating func rest() -> ArraySlice<UInt8> { defer { s = [] }; return s }
}

extension Array where Element == UInt8 {
    mutating func put<T: FixedWidthInteger>(_ v: T) {
        Swift.withUnsafeBytes(of: v.bigEndian) { append(contentsOf: $0) }
    }
}

/// Duration between two timestamps, clamped at 0 (never traps on underflow).
/// Host and iPad clocks are only synced to within a fraction of a millisecond,
/// so a short stage measured across the two can come out slightly negative.
public func span(from start: UInt64, to end: UInt64) -> UInt64 {
    end > start ? end - start : 0
}

/// Monotonic microseconds on this device.
public func nowUs() -> UInt64 {
    DispatchTime.now().uptimeNanoseconds / 1000
}

/// NTP-style host/iPad clock offset; same algorithm as proto::ClockSync.
/// Keeps the lowest-RTT sample of the last 16 (a pong stuck behind a video
/// frame has a long RTT and a skewed estimate).
public struct ClockSync {
    private var samples: [(rtt: UInt64, offset: Int64)] = []
    static let window = 16

    public init() {}

    public mutating func add(t0Client: UInt64, t1Host: UInt64, t3Client: UInt64) {
        guard t3Client >= t0Client else { return }
        let rtt = t3Client - t0Client
        let mid = (t0Client + t3Client) / 2
        if samples.count == ClockSync.window { samples.removeFirst() }
        samples.append((rtt, Int64(bitPattern: t1Host) - Int64(bitPattern: mid)))
    }

    /// host clock - iPad clock.
    public var offsetUs: Int64? { samples.min { $0.rtt < $1.rtt }?.offset }
    public var bestRttUs: UInt64? { samples.map(\.rtt).min() }

    public func hostToClient(_ hostUs: UInt64) -> UInt64? {
        offsetUs.map { UInt64(bitPattern: Int64(bitPattern: hostUs) - $0) }
    }
}
