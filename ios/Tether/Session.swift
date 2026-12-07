import Foundation
import TetherCore

/// Protocol logic for one connection, independent of the UI.
/// Phase 2: clock sync + receive statistics (no decoding yet). The stats are
/// sent back so the laptop log shows real USB transfer times.
final class Session {
    enum Status: Equatable {
        case waiting(lastError: String?)
        case connected
    }

    private let conn: Connection
    private let lock = NSLock()
    private var clock = ClockSync()
    private var config: (w: UInt16, h: UInt16, fps: UInt16)?
    private var frames = 0
    private var bytes = 0
    private var transferSum: UInt64 = 0
    private var encodeSum: UInt64 = 0
    private var queueSum: UInt64 = 0
    private var totalSum: UInt64 = 0
    private var totalMax: UInt64 = 0
    private var gotKeyframe = false
    private var timer: DispatchSourceTimer?
    private var pings = 0
    private var lastTick = nowUs()

    /// Main-thread callbacks.
    var onStatus: (Status) -> Void = { _ in }
    var onStats: (String) -> Void = { _ in }

    init(fd: Int32) {
        conn = Connection(fd: fd)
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
        // Stats once a second.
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
        if now - lastTick >= 1_000_000 {
            report(seconds: Double(now - lastTick) / 1e6)
            lastTick = now
        }
    }

    private func handle(_ m: Msg) {
        switch m {
        case let .config(_, w, h, fps):
            lock.lock(); config = (w, h, fps); lock.unlock()
        case let .video(_, flags, captureUs, encodedUs, sendUs, data):
            let recv = nowUs()
            if !gotKeyframe {
                guard flags & flagKeyframe != 0 else { conn.send(.keyframeRequest); return }
                gotKeyframe = true
            }
            lock.lock()
            frames += 1
            bytes += data.count
            encodeSum += encodedUs &- captureUs
            queueSum += sendUs &- encodedUs
            if let send = clock.hostToClient(sendUs), let cap = clock.hostToClient(captureUs) {
                transferSum += recv &- send
                let total = recv &- cap
                totalSum += total
                totalMax = max(totalMax, total)
            }
            lock.unlock()
        case let .pong(clientUs, hostUs):
            lock.lock(); clock.add(t0Client: clientUs, t1Host: hostUs, t3Client: nowUs()); lock.unlock()
        default:
            break
        }
    }

    private func report(seconds: Double) {
        lock.lock()
        let n = max(frames, 1)
        var s = Stats()
        s.fpsX10 = UInt16(min(Double(frames) / seconds * 10, 65535))
        s.encodeUs = UInt32(clamping: encodeSum / UInt64(n))
        s.queueUs = UInt32(clamping: queueSum / UInt64(n))
        s.transferUs = UInt32(clamping: transferSum / UInt64(n))
        s.totalUs = UInt32(clamping: totalSum / UInt64(n)) // Phase 2: until *received* (no decode yet)
        s.totalMaxUs = UInt32(clamping: totalMax)
        let mbit = Double(bytes) * 8 / seconds / 1e6
        let rtt = Double(clock.bestRttUs ?? 0) / 1000
        let cfg = config.map { "\($0.w)×\($0.h)@\($0.fps)" } ?? "no stream yet"
        frames = 0; bytes = 0; encodeSum = 0; queueSum = 0; transferSum = 0; totalSum = 0; totalMax = 0
        lock.unlock()
        conn.send(.stats(s))
        let ms = { (us: UInt32) in String(format: "%.1f", Double(us) / 1000) }
        let line = String(format: "%@  %.1f fps  %.2f Mbit/s  rtt %.2f ms\n", cfg, Double(s.fpsX10) / 10, mbit, rtt)
            + "encode \(ms(s.encodeUs))  queue \(ms(s.queueUs))  usb \(ms(s.transferUs))  capture→received \(ms(s.totalUs)) ms"
        DispatchQueue.main.async { self.onStats(line) }
    }
}
