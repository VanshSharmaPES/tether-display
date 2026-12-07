import CoreGraphics
import CoreVideo
import Foundation
import TetherCore

/// Protocol logic for one connection: clock sync, decode + display, input,
/// and per-second latency stats (shown in the overlay and sent to the laptop log).
///
/// Latency stages (all converted to iPad time with ClockSync):
///   encode   host: frame left PipeWire -> encoded
///   queue    host: encoded -> written to the socket
///   usb      host write -> iPad received (usbmux + cable)
///   decode   received -> VideoToolbox returned the frame
///   display  decoded -> handed to the display layer (shows on the next refresh)
///   total    frame left PipeWire on the laptop -> handed to the display layer
final class Session {
    enum Status: Equatable {
        case waiting(lastError: String?)
        case connected
    }

    private let conn: Connection
    private weak var video: VideoView?
    private let decoder = VideoDecoder()
    private let lock = NSLock()
    private var clock = ClockSync()
    private var config: (w: UInt16, h: UInt16, fps: UInt16)?
    private var gotKeyframe = false
    private var lastKeyRequest: UInt64 = 0
    private var timer: DispatchSourceTimer?
    private var pings = 0
    private var lastTick = nowUs()
    private var acc = Acc()

    private struct Acc {
        var frames = 0, bytes = 0, dropped: UInt32 = 0
        var encode: UInt64 = 0, queue: UInt64 = 0, usb: UInt64 = 0, decode: UInt64 = 0
        var display: UInt64 = 0, total: UInt64 = 0, totalMax: UInt64 = 0
    }

    /// Main-thread callbacks.
    var onStatus: (Status) -> Void = { _ in }
    var onStats: (String) -> Void = { _ in }

    init(fd: Int32, video: VideoView) {
        conn = Connection(fd: fd)
        self.video = video
        video.send = { [weak conn] m in conn?.send(m) }
        conn.onMessage = { [weak self] m in self?.handle(m) }
        conn.onClose = { [weak self] why in
            self?.timer?.cancel()
            DispatchQueue.main.async { self?.onStatus(.waiting(lastError: why)) }
        }
    }

    func start() {
        conn.start()
        DispatchQueue.main.async { self.onStatus(.connected) }
        // Pings: 10 ms apart for the first 20 (fast clock sync), then 5/s.
        // The laptop treats 3 s of silence as a dropped cable.
        let t = DispatchSource.makeTimerSource(queue: DispatchQueue.global(qos: .userInteractive))
        t.schedule(deadline: .now(), repeating: .milliseconds(10))
        t.setEventHandler { [weak self] in self?.tick() }
        t.resume()
        timer = t
    }

    func close(_ why: String) { conn.close(why) }

    private func tick() {
        pings += 1
        if pings < 20 || pings % 20 == 0 { conn.send(.ping(clientUs: nowUs())) }
        let now = nowUs()
        if span(from: lastTick, to: now) >= 1_000_000 {
            report(seconds: Double(span(from: lastTick, to: now)) / 1e6)
            lastTick = now
        }
    }

    /// Runs on the socket reader thread.
    private func handle(_ m: Msg) {
        switch m {
        case let .config(_, w, h, fps):
            lock.lock(); config = (w, h, fps); lock.unlock()
            video?.videoSize = CGSize(width: Int(w), height: Int(h))
        case let .video(_, flags, captureUs, encodedUs, sendUs, data):
            let recv = nowUs()
            if !gotKeyframe && flags & flagKeyframe == 0 {
                requestKeyframe() // joined mid-stream: nothing decodable until an IDR
                lock.lock(); acc.dropped += 1; lock.unlock()
                return
            }
            let frame: CVPixelBuffer
            do {
                frame = try decoder.decode(data)
                gotKeyframe = true
            } catch {
                gotKeyframe = false
                requestKeyframe()
                lock.lock(); acc.dropped += 1; lock.unlock()
                return
            }
            let decoded = nowUs()
            video?.show(frame)
            let shown = nowUs()
            lock.lock()
            acc.frames += 1
            acc.bytes += data.count
            // span() never goes negative: clock-sync error (a fraction of a ms)
            // can put "received" slightly before "sent" in iPad time, and an
            // unsigned underflow used to crash the app (Swift traps on overflow).
            acc.encode += span(from: captureUs, to: encodedUs)
            acc.queue += span(from: encodedUs, to: sendUs)
            acc.decode += span(from: recv, to: decoded)
            acc.display += span(from: decoded, to: shown)
            if let send = clock.hostToClient(sendUs), let cap = clock.hostToClient(captureUs) {
                acc.usb += span(from: send, to: recv)
                let total = span(from: cap, to: shown)
                acc.total += total
                acc.totalMax = max(acc.totalMax, total)
            }
            lock.unlock()
        case let .pong(clientUs, hostUs):
            lock.lock(); clock.add(t0Client: clientUs, t1Host: hostUs, t3Client: nowUs()); lock.unlock()
        default:
            break
        }
    }

    private func requestKeyframe() {
        let now = nowUs()
        guard span(from: lastKeyRequest, to: now) > 250_000 else { return }
        lastKeyRequest = now
        conn.send(.keyframeRequest)
    }

    private func report(seconds: Double) {
        lock.lock()
        let a = acc
        acc = Acc()
        let rtt = Double(clock.bestRttUs ?? 0) / 1000
        let cfg = config.map { "\($0.w)×\($0.h)" } ?? "no stream yet"
        lock.unlock()

        let n = UInt64(max(a.frames, 1))
        var s = Stats()
        s.fpsX10 = UInt16(min(Double(a.frames) / seconds * 10, 65535))
        s.encodeUs = UInt32(clamping: a.encode / n)
        s.queueUs = UInt32(clamping: a.queue / n)
        s.transferUs = UInt32(clamping: a.usb / n)
        s.decodeUs = UInt32(clamping: a.decode / n)
        s.displayUs = UInt32(clamping: a.display / n)
        s.totalUs = UInt32(clamping: a.total / n)
        s.totalMaxUs = UInt32(clamping: a.totalMax)
        s.dropped = a.dropped
        conn.send(.stats(s))

        let ms = { (us: UInt32) in String(format: "%.1f", Double(us) / 1000) }
        let mbit = Double(a.bytes) * 8 / seconds / 1e6
        let line = String(format: "%@  %.0f fps  %.1f Mbit/s  rtt %.1f ms  dropped %u\n", cfg, Double(s.fpsX10) / 10, mbit, rtt, a.dropped)
            + "encode \(ms(s.encodeUs)) + usb \(ms(s.transferUs)) + decode \(ms(s.decodeUs)) + display \(ms(s.displayUs))"
            + "  =  \(ms(s.totalUs)) ms (max \(ms(s.totalMaxUs)))\n+ screen refresh (up to 16.7 ms), not included"
        DispatchQueue.main.async { self.onStats(line) }
    }
}
